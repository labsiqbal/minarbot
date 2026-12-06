//! Hosted Hub links.
//!
//! A real hosted Hub (`minarbot-server --hub test-fixture`) runs with a
//! manual clock; node servers enroll through browser approval and talk to it
//! over real WebSockets through the kit's [`HubTransport`]. Received frames
//! can be rewritten and sent frames held or dropped.
//!
//! [`HubTransport`]: minarbot_testkit::hosted_hub::HubTransport

mod cases;
mod effects;
mod fixture;
mod meter;
