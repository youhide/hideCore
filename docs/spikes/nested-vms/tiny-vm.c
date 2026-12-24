/* The smallest VM that proves something: it adds 2 and 3 on a processor of its own, tells the
 * sum through a device, and ends. Static, so that it runs in any container:
 *
 *     gcc -static -O1 -o tiny-vm tiny-vm.c
 *     docker run --rm --device /dev/kvm -v "$PWD/tiny-vm:/tiny-vm:ro" alpine /tiny-vm
 */
#include <err.h>
#include <fcntl.h>
#include <linux/kvm.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define CODE_AT 0x10000
#define ENOUGH 0x1000

#ifdef __x86_64__
/* In real mode: add al, bl; add al, '0'; out 0xf8, al; hlt */
static const unsigned char code[] = {0x00, 0xd8, 0x04, '0', 0xe6, 0xf8, 0xf4};

static void prepare(int vm, int cpu) {
    struct kvm_sregs special;
    struct kvm_regs regs = {.rip = 0, .rax = 2, .rbx = 3, .rflags = 2};
    (void)vm;
    if (ioctl(cpu, KVM_GET_SREGS, &special) < 0) err(1, "KVM_GET_SREGS");
    special.cs.base = CODE_AT;
    special.cs.selector = CODE_AT >> 4;
    if (ioctl(cpu, KVM_SET_SREGS, &special) < 0) err(1, "KVM_SET_SREGS");
    if (ioctl(cpu, KVM_SET_REGS, &regs) < 0) err(1, "KVM_SET_REGS");
}
#else
/* add w0, w0, w2; add w0, w0, #'0'; strb w0, [x1]; w0 = SYSTEM_OFF; hvc #0 */
static const unsigned int code[] = {0x0b020000, 0x1100c000, 0x39000020,
                                    0x52800100, 0x72b08000, 0xd4000002};

static void set(int cpu, int number, unsigned long value) {
    struct kvm_one_reg reg = {
        .id = KVM_REG_ARM64 | KVM_REG_SIZE_U64 | KVM_REG_ARM_CORE | (number * 2),
        .addr = (unsigned long)&value,
    };
    if (ioctl(cpu, KVM_SET_ONE_REG, &reg) < 0) err(1, "KVM_SET_ONE_REG");
}

static void prepare(int vm, int cpu) {
    struct kvm_vcpu_init init;
    if (ioctl(vm, KVM_ARM_PREFERRED_TARGET, &init) < 0) err(1, "KVM_ARM_PREFERRED_TARGET");
    init.features[0] |= 1 << KVM_ARM_VCPU_PSCI_0_2;
    if (ioctl(cpu, KVM_ARM_VCPU_INIT, &init) < 0) err(1, "KVM_ARM_VCPU_INIT");
    set(cpu, 0, 2);
    set(cpu, 2, 3);
    set(cpu, 1, 0x9000000); /* where there is no memory */
    set(cpu, 32, CODE_AT);  /* pc */
}
#endif

int main(void) {
    setvbuf(stdout, NULL, _IONBF, 0);
    alarm(20);
    int kvm = open("/dev/kvm", O_RDWR | O_CLOEXEC);
    if (kvm < 0) err(1, "/dev/kvm, as user %d", getuid());
    int vm = ioctl(kvm, KVM_CREATE_VM, 0UL);
    if (vm < 0) err(1, "KVM_CREATE_VM");
    void *memory = mmap(NULL, ENOUGH, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (memory == MAP_FAILED) err(1, "memory");
    memcpy(memory, code, sizeof code);
    struct kvm_userspace_memory_region region = {
        .guest_phys_addr = CODE_AT,
        .memory_size = ENOUGH,
        .userspace_addr = (unsigned long)memory,
    };
    if (ioctl(vm, KVM_SET_USER_MEMORY_REGION, &region) < 0) err(1, "KVM_SET_USER_MEMORY_REGION");
    int cpu = ioctl(vm, KVM_CREATE_VCPU, 0UL);
    if (cpu < 0) err(1, "KVM_CREATE_VCPU");
    prepare(vm, cpu);
    int size = ioctl(kvm, KVM_GET_VCPU_MMAP_SIZE, 0);
    struct kvm_run *run = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, cpu, 0);
    if (run == MAP_FAILED) err(1, "the processor's state");
    for (;;) {
        if (ioctl(cpu, KVM_RUN, 0) < 0) err(1, "KVM_RUN");
        switch (run->exit_reason) {
        case KVM_EXIT_IO:
            printf("2 + 3 in a VM: %c\n", ((char *)run)[run->io.data_offset]);
            break;
        case KVM_EXIT_MMIO:
            printf("2 + 3 in a VM: %c\n", run->mmio.data[0]);
            break;
        case KVM_EXIT_HLT:
        case KVM_EXIT_SYSTEM_EVENT:
            return 0;
        default:
            errx(1, "it ended with %d", run->exit_reason);
        }
    }
}
