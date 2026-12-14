## 1. Compiling the ISO

### First Download The following Dependencies:

1. Rust

```
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup update
rustup target add x86_64-unknown-none
```

2. System pachages

- Build-essential     |         This gives the `make` command used to compile the iso that `build.rs` needs.
- grub-pc-bin         |         The BIOS version for GRUB that goes into the ISO and onto Installed disks.
- grub0cinnib         |         grub-mkrescue Builds the iso and grub-mkimage (Builds core.img).
- xorriso             |         writes the ISO file for grub-mkrescue.
- mtools              |         mmd/mcopy, which put files into system.img.
- dosfstools          |         mkfs.fat, which formats system.img as FAT16.
- qumu-syste,-x86     |         Only needed to run in QUMU but not nessessary.
- git                 |         To Pull the repo from github

### To install necessary packages

```
sudo apt install build-essential grub-pc-bin grub-common xorriso mtools dosfstools qemu-system-x86
```

3. DOWNLOAD THE KERNEL:
   
To download the Kernel from our official source run the command below:

for the love of god dont forget to pick the correct directory.

```
git clone (LINK TO THE GITHUB REPO)
```

4. Compile KKKernal

to do this enter the directory with the `make file`

```
make run
```

