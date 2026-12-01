#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() -> Result<(), String> {
    windows::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("This example requires Windows with D3D11 hardware support.");
    std::process::ExitCode::FAILURE
}
