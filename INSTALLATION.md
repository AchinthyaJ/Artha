# Installing Artha

Artha is built using Rust, so you will need `cargo` to build and install it from source.

## Prerequisites
- [Rust & Cargo](https://rustup.rs/) (latest stable version)

## Installation Steps

1. **Clone or Download the Repository:**
   Ensure you are in the root directory of the Artha project (which contains the `Cargo.toml` file mapping the workspace).

2. **Build and Install via Cargo:**
   Run the following command to compile the language and install the `artha` binary to your system:
   ```bash
   cargo install --path artha-cli
   ```

3. **Verify the Installation:**
   After the installation finishes, you can check that the `artha` CLI is successfully installed:
   ```bash
   artha version
   ```

## Usage

### Run a script
To run an Artha program (`.artha` file), use the `run` command:
```bash
artha run main.artha
```
If you omit `run` and just pass a file, or if you simply type `artha` in a folder with a `main.artha` file, it will execute automatically.

### Interactive REPL
To start the interactive shell and run Artha commands line-by-line:
```bash
artha repl
```
Type `quit` or `exit` to close the REPL.
