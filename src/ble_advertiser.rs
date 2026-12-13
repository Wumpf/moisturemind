use embassy_executor::Spawner;
use nrf_softdevice::{Softdevice, ble};

use crate::data_sampling::{MEASUREMENTS, Measurements};

const ADVERTISING_DURATION_SECS: u16 = 2;

// Observed moisture readings become unreliable around this battery voltage.
// Use the voltage sampled under sensor load, not a resting/post-advertising value.
const MOISTURE_CUTOFF_MV: u16 = 3250;

// Home Assistant keeps trigger-based devices available between transmissions.
const BTHOME_TRIGGER_BASED: u8 = 1 << 2;

const BTHOME_VOLTAGE_U16: u8 = 0x0C; // Millivolts (BTHome scales by 0.001 V).
const BTHOME_POWER: u8 = 0x10; // Binary power presence, not watts.
const BTHOME_BATTERY_CHARGING: u8 = 0x16;
const BTHOME_MOISTURE_U8: u8 = 0x2F;

async fn advertise_readings(sd: &'static Softdevice, data: Measurements) {
    // Our custom service UUID `d805d254-01f2-42c2-ab6c-798366bf1a4d` in little endian.
    // Disabled, see below why.
    // const SERVICE_UUID: [u8; 16] = [
    //     0x4d, 0x1a, 0xbf, 0x66, 0x83, 0x79, 0x6c, 0xab, 0xc2, 0x42, 0xf2, 0x01, 0x54, 0xd2, 0x05,
    //     0xd8,
    // ];

    let config = ble::peripheral::Config {
        timeout: Some(ADVERTISING_DURATION_SECS * 100), // Timeout units are 10 ms.
        interval: 160, // 100ms (Advertising interval in 0.625ms units - doc has a bug.)

        // Enable BLE5 2Mbit connection - this should end up using less battery since racing to sleep radio usually uses least power.
        // Practically my Android BLE scanner app reports no secondary phy used though.
        secondary_phy: ble::Phy::M2,
        // TODO: tweak power config?
        ..ble::peripheral::Config::default()
    };

    // See https://bthome.io/format/
    const BTHOME_UUID: [u8; 2] = 0xFCD2_u16.to_le_bytes(); // 0xFCD2 BTHome service UUID (sponsored by Allterco Robotics)
    const BTHOME_FLAGS: u8 = (2 << 5) | BTHOME_TRIGGER_BASED; // BTHome v2, unencrypted.

    let voltage = data.battery.millivolts.to_le_bytes();

    // Package data for bthome.
    let bthome_service_data = [
        BTHOME_UUID[0],
        BTHOME_UUID[1],
        BTHOME_FLAGS,
        // Voltage (under load) in millivolts.
        BTHOME_VOLTAGE_U16,
        voltage[0],
        voltage[1],
        // USB power status (0 = not powered, 1 = powered).
        BTHOME_POWER,
        u8::from(data.usb_power),
        // Battery charging status (0 = not charging, 1 = charging).
        BTHOME_BATTERY_CHARGING,
        u8::from(data.battery.charging),
        // Moisture level as a percentage (0-100).
        BTHOME_MOISTURE_U8,
        data.moisture,
    ];

    // Omit the entire moisture object at/below the cutoff, not a fabricated 0%.
    // Voltage, USB power and charging status remain available.
    let bthome_service_data = if data.battery.millivolts <= MOISTURE_CUTOFF_MV {
        &bthome_service_data[..10]
    } else {
        &bthome_service_data[..]
    };
    // The legacy advertisement is 30 of 31 bytes, or 28 without moisture.

    // I tried using extended advertisng (part of BLE5). But neither the scanner on my phone nor HA's scanner could see the device anymore.
    // ("legacy" just means we have the older 31 byte advertisement package)
    let advertisement_data = ble::advertisement_builder::LegacyAdvertisementBuilder::new()
        .flags(&[
            // TODO: Using `LimitedDiscovery` would make sense. Llm says we have to set a timeout for this!
            ble::advertisement_builder::Flag::GeneralDiscovery,
            // Tell everyone we're only supporting BLE, not classic Bluetooth.
            ble::advertisement_builder::Flag::LE_Only,
        ])
        // 16bit service IDs are used for standard services.
        // Our device doesn't fit any in particular, so we should set a 128bit custom service ID instead.
        // However, it gets a bit hard to squeeze this into the 31 advertisement package
        // .services_128(
        //     ble::advertisement_builder::ServiceList::Complete,
        //     &[SERVICE_UUID],
        // )
        .raw(
            ble::advertisement_builder::AdvertisementDataType::SERVICE_DATA_16,
            bthome_service_data,
        )
        .full_name("Moisturemind")
        .build();

    // Not doing allowing any scanning, everywhing we have to say is in the advertisement.
    // let adv = ble::peripheral::NonconnectableAdvertisement::ExtendedNonscannableUndirected {
    //     set_id: 0,
    //     anonymous: false,
    //     adv_data: &advertisement_data,
    // };
    let adv = ble::peripheral::NonconnectableAdvertisement::NonscannableUndirected {
        adv_data: &advertisement_data,
    };

    let _advertise_result = ble::peripheral::advertise(sd, adv, &config).await; // Timeout is one of the errors.
}

#[embassy_executor::task]
async fn advertise_readings_task(sd: &'static Softdevice) -> ! {
    let mut receiver = MEASUREMENTS.receiver().unwrap();
    loop {
        // No advertising before the first sample or between measurement bursts.
        let data = receiver.changed().await;
        advertise_readings(sd, data).await;
    }
}

pub async fn setup_ble_advertising(spawner: Spawner, sd: &'static Softdevice) {
    spawner.spawn(advertise_readings_task(sd).unwrap());
}
