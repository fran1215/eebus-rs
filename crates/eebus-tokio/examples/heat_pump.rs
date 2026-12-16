//! The smallest useful EEBUS device: a heat pump whose power consumption an energy
//! manager or control box may limit (LPC, Controllable System). The README shows it as
//! the quick start.
//!
//! ```sh
//! cargo run -p eebus-tokio --example heat_pump -- <SKI of the control box>
//! ```
//!
//! It creates a new identity on every start; a real device stores it (see the `lpc`
//! example), because its SKI is how other devices know it.
#![expect(clippy::print_stdout, reason = "the example reports to the terminal")]

use core::error::Error;

use eebus_ship::Ski;
use eebus_ship_tokio::{Identity, NodeConfig};
use eebus_spine::model::{DeviceTypeType, EntityTypeType};
use eebus_spine::{LocalDevice, LocalEntity, SpineConfig};
use eebus_tokio::{EebusConfig, EebusEvent, EebusNode};
use eebus_usecases::UseCaseEvent;
use eebus_usecases::lpc::{CsEvent, CsLpc, CsLpcConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let control_box: Ski = std::env::args()
        .nth(1)
        .ok_or("usage: heat_pump <SKI of the control box>")?
        .parse()?;

    // SHIP: the node's certificate, SHIP ID and mDNS name.
    let identity = Identity::generate("Example heat pump")?;
    let ship = NodeConfig::new(identity, "EXAMPLE-HP-0001", "Example heat pump");

    // SPINE: a device with one heat pump entity, and the LPC actor on it. Without word
    // from the control box, the heat pump keeps below the 4.2 kW failsafe limit.
    let mut device = LocalDevice::new(
        "d:_n:EXAMPLE_HP-0001",
        Some(DeviceTypeType::HeatGenerationSystem),
    );
    device.add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))?;
    let lpc = CsLpc::new(&mut device, &[1], CsLpcConfig::new(4_200.0))?;

    let config = EebusConfig {
        ship,
        device,
        spine: SpineConfig::default(),
    };
    let mut node = EebusNode::with_use_cases(config, lpc).await?;
    println!("SKI {}", node.ski().to_user_string());
    node.register(control_box);

    while let Some(event) = node.next_event().await {
        if let EebusEvent::UseCase(UseCaseEvent::CsLpc(CsEvent::StateChanged {
            state,
            power_limit,
        })) = event
        {
            println!("{state:?}: keep below {power_limit:?} W");
        }
    }
    Ok(())
}
