#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() {
    if phira_vrenxz::net_probe() {
        return;
    }
    phira_vrenxz::quad_main();
}
