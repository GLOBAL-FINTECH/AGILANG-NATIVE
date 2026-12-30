# AGI Kernel 0.1

A bootable x86-64 BIOS experiment written in AGILANG. Target QEMU with a 64-bit CPU. The portable browser interpreter is not involved.

## Build and run

From the repository root on Ubuntu with Rust, GCC and GNU binutils installed:

```sh
sudo apt-get install grub-pc-bin grub-common xorriso mtools qemu-system-x86 seabios
cargo build --release -p agilang-native-cli -p agilang-runtime-abi
(cd kernel && ../target/release/agilang run kernel.agi)
bash kernel/build.sh
bash kernel/test.sh
```

For an interactive VM, extract the ISO from the CI artifact or use the local build.

```sh
qemu-system-x86_64 -m 64 -nic none -serial stdio -cdrom kernel/build/agi-kernel.iso
```

Expect AGI Kernel Started, a memory check and 63 free pages. After its checks the CPU halts with interrupts disabled. Close QEMU to exit. There is no shell. Tests attach a debug exit device and expect status 33. The interactive command omits that device.

## Boundaries

- kernel.agi implements the boot policy, bounded monotonic allocator, diagnostics and self-tests. Its hosted main tests rejection paths. The kernel entry returns the reserved scratch page address or zero.
- entry.S receives the Multiboot 1 handoff from GRUB, enters long mode, sets the stack, implements print via COM1 and VGA, and tests both ends of the assigned page. It assumes a long-mode CPU and BIOS text mode. The initial 1 GiB identity map is a bootstrap mapping, not a RAM inventory.
- kernel.ld reserves the stack, bootstrap page tables and a private 64-page arena within the loaded image. No general memory map is assumed. Pages cannot yet be released.
- build.sh uses the existing AGILANG C backend. GCC compiles the emitted intermediate source, and the linker discards unused hosted helpers. No hosted runtime or C library is linked into the ELF. Use integer-only paths and literal diagnostics here. The compiler does not yet enforce a kernel-specific language subset.

This is a VM prototype, with no disk installation, interrupt handlers, scheduling, protection boundaries, UEFI or physical hardware validation.
