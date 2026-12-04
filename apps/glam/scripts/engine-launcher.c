/* A real macOS executable identity for Python's CoreBluetooth helper. */
#ifdef AMARAN_LAUNCHER_TEST
#include <CoreFoundation/CoreFoundation.h>
#include <Security/Security.h>
#include <dlfcn.h>
#include <mach-o/dyld.h>
#include <mach-o/loader.h>
#include <mach-o/nlist.h>
#include <mach/mach.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#else
#include <Python.h>
#include <CoreFoundation/CoreFoundation.h>
#include <Security/Security.h>
#include <dlfcn.h>
#include <mach-o/dyld.h>
#include <mach-o/loader.h>
#include <mach-o/nlist.h>
#include <mach/mach.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#endif

#define AMARAN_SDK_WORKER_ENV "AMARAN_SDK_WORKER"
#define AMARAN_SDK_READY_ENV "AMARAN_SDK_EPHEMERAL_KEYS"

static const char amaran_private_tag[] = "com.apple.sample.privatekey/0";
static const char amaran_public_tag[] = "com.apple.sample.publickey/0";
static volatile int amaran_hook_ready;

static int amaran_worker_mode(void) {
    const char *value = getenv(AMARAN_SDK_WORKER_ENV);
    return value != NULL && strcmp(value, "1") == 0;
}

static int amaran_cf_boolean(CFTypeRef value, int *result) {
    if (value == NULL || CFGetTypeID(value) != CFBooleanGetTypeID()) return 0;
    *result = CFBooleanGetValue((CFBooleanRef)value) ? 1 : 0;
    return 1;
}

static int amaran_cf_integer(CFTypeRef value, int *result) {
    if (value == NULL || CFGetTypeID(value) != CFNumberGetTypeID()) return 0;
    return CFNumberGetValue((CFNumberRef)value, kCFNumberIntType, result) ? 1 : 0;
}

static int amaran_cf_data_matches(CFTypeRef value, const char *bytes, size_t length) {
    if (value == NULL || CFGetTypeID(value) != CFDataGetTypeID()) return 0;
    CFDataRef data = (CFDataRef)value;
    return CFDataGetLength(data) == (CFIndex)length &&
           memcmp(CFDataGetBytePtr(data), bytes, length) == 0;
}

/* The vendor's exact persistent EC-256 request, including the sample tags. */
static int amaran_vendor_request(CFDictionaryRef parameters) {
    if (parameters == NULL || CFGetTypeID(parameters) != CFDictionaryGetTypeID()) return 0;
    if (CFDictionaryGetCount(parameters) != 4) return 0;
    CFTypeRef key_type = CFDictionaryGetValue(parameters, kSecAttrKeyType);
    if (key_type == NULL || !CFEqual(key_type, kSecAttrKeyTypeEC)) return 0;
    int bits = 0;
    if (!amaran_cf_integer(CFDictionaryGetValue(parameters, kSecAttrKeySizeInBits), &bits) || bits != 256) return 0;
    CFTypeRef private_attrs = CFDictionaryGetValue(parameters, kSecPrivateKeyAttrs);
    CFTypeRef public_attrs = CFDictionaryGetValue(parameters, kSecPublicKeyAttrs);
    if (private_attrs == NULL || CFGetTypeID(private_attrs) != CFDictionaryGetTypeID()) return 0;
    if (public_attrs == NULL || CFGetTypeID(public_attrs) != CFDictionaryGetTypeID()) return 0;
    if (CFDictionaryGetCount((CFDictionaryRef)private_attrs) != 2) return 0;
    if (CFDictionaryGetCount((CFDictionaryRef)public_attrs) != 2) return 0;
    int permanent = 0;
    if (!amaran_cf_boolean(CFDictionaryGetValue((CFDictionaryRef)private_attrs, kSecAttrIsPermanent), &permanent) || !permanent) return 0;
    if (!amaran_cf_boolean(CFDictionaryGetValue((CFDictionaryRef)public_attrs, kSecAttrIsPermanent), &permanent) || !permanent) return 0;
    if (!amaran_cf_data_matches(CFDictionaryGetValue((CFDictionaryRef)private_attrs, kSecAttrApplicationTag),
                                amaran_private_tag, sizeof(amaran_private_tag) - 1)) return 0;
    if (!amaran_cf_data_matches(CFDictionaryGetValue((CFDictionaryRef)public_attrs, kSecAttrApplicationTag),
                                amaran_public_tag, sizeof(amaran_public_tag) - 1)) return 0;
    return 1;
}

static OSStatus amaran_ephemeral_pair(SecKeyRef *public_key, SecKeyRef *private_key) {
    CFMutableDictionaryRef attributes = CFDictionaryCreateMutable(
        kCFAllocatorDefault, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    if (attributes == NULL) return errSecAllocate;
    int bits = 256;
    CFNumberRef key_size = CFNumberCreate(kCFAllocatorDefault, kCFNumberIntType, &bits);
    if (key_size == NULL) {
        CFRelease(attributes);
        return errSecAllocate;
    }
    CFDictionarySetValue(attributes, kSecAttrKeyType, kSecAttrKeyTypeEC);
    CFDictionarySetValue(attributes, kSecAttrKeySizeInBits, key_size);
    /* Explicit false: never rely on a platform default or the legacy keychain. */
    CFDictionarySetValue(attributes, kSecAttrIsPermanent, kCFBooleanFalse);
    CFRelease(key_size);
    CFErrorRef error = NULL;
    SecKeyRef private = SecKeyCreateRandomKey(attributes, &error);
    CFRelease(attributes);
    if (private == NULL) {
        OSStatus status = errSecParam;
        if (error != NULL) {
            status = (OSStatus)CFErrorGetCode(error);
            CFRelease(error);
        }
        return status;
    }
    SecKeyRef public = SecKeyCopyPublicKey(private);
    if (public == NULL) {
        CFRelease(private);
        return errSecParam;
    }
    *public_key = public;
    *private_key = private;
    return errSecSuccess;
}

static OSStatus amaran_SecKeyGeneratePair(CFDictionaryRef parameters, SecKeyRef *public_key, SecKeyRef *private_key);

static int amaran_patch_slot(void **slot, void *replacement) {
    if (*slot == replacement) return 1;
    long page_size = sysconf(_SC_PAGESIZE);
    if (page_size <= 0) return 0;
    vm_address_t page = (vm_address_t)((uintptr_t)slot & ~((uintptr_t)page_size - 1));
    kern_return_t result = vm_protect(mach_task_self(), page, (vm_size_t)page_size, false,
                                      VM_PROT_READ | VM_PROT_WRITE | VM_PROT_COPY);
    if (result != KERN_SUCCESS) return 0;
    *slot = replacement;
    return *slot == replacement;
}

static int amaran_patch_image(const struct mach_header *header, intptr_t slide) {
    if (!amaran_worker_mode() || header == NULL || header->magic != MH_MAGIC_64) return 0;
    Dl_info info;
    if (dladdr((const void *)header, &info) == 0 || info.dli_fname == NULL) return 0;
    const char *name = strrchr(info.dli_fname, '/');
    name = name != NULL ? name + 1 : info.dli_fname;
    if (strcmp(name, "PyMeshSDK.so") != 0) return 0;

    const struct mach_header_64 *mach = (const struct mach_header_64 *)header;
    const uint8_t *command_base = (const uint8_t *)(mach + 1);
    const uint8_t *command_end = command_base + mach->sizeofcmds;
    const struct symtab_command *symtab = NULL;
    const struct dysymtab_command *dysymtab = NULL;
    for (const uint8_t *cursor = command_base; cursor + sizeof(struct load_command) <= command_end; ) {
        const struct load_command *command = (const struct load_command *)cursor;
        if (command->cmdsize < sizeof(struct load_command) || cursor + command->cmdsize > command_end) return 0;
        if (command->cmd == LC_SYMTAB) symtab = (const struct symtab_command *)command;
        else if (command->cmd == LC_DYSYMTAB) dysymtab = (const struct dysymtab_command *)command;
        cursor += command->cmdsize;
    }
    if (symtab == NULL || dysymtab == NULL) return 0;

    const struct nlist_64 *symbols = (const struct nlist_64 *)((const uint8_t *)mach + symtab->symoff);
    const char *strings = (const char *)mach + symtab->stroff;
    const uint32_t *indirect = (const uint32_t *)((const uint8_t *)mach + dysymtab->indirectsymoff);
    int patched = 0;
    for (const uint8_t *cursor = command_base; cursor + sizeof(struct load_command) <= command_end; ) {
        const struct load_command *command = (const struct load_command *)cursor;
        if (command->cmdsize < sizeof(struct load_command) || cursor + command->cmdsize > command_end) return patched;
        if (command->cmd == LC_SEGMENT_64) {
            const struct segment_command_64 *segment = (const struct segment_command_64 *)command;
            const struct section_64 *section = (const struct section_64 *)(segment + 1);
            for (uint32_t i = 0; i < segment->nsects; ++i, ++section) {
                if (strcmp(section->sectname, "__la_symbol_ptr") != 0 &&
                    strcmp(section->sectname, "__nl_symbol_ptr") != 0 &&
                    strcmp(section->sectname, "__got") != 0) continue;
                uint32_t count = (uint32_t)(section->size / sizeof(void *));
                if ((uint64_t)section->reserved1 + count > dysymtab->nindirectsyms) continue;
                for (uint32_t j = 0; j < count; ++j) {
                    uint32_t symbol_index = indirect[section->reserved1 + j];
                    if (symbol_index == INDIRECT_SYMBOL_LOCAL || symbol_index == INDIRECT_SYMBOL_ABS) continue;
                    if (symbol_index >= symtab->nsyms) continue;
                    const struct nlist_64 *symbol = &symbols[symbol_index];
                    if (symbol->n_un.n_strx == 0 || symbol->n_un.n_strx >= symtab->strsize) continue;
                    const char *symbol_name = strings + symbol->n_un.n_strx;
                    if (strcmp(symbol_name, "_SecKeyGeneratePair") != 0 &&
                        strcmp(symbol_name, "SecKeyGeneratePair") != 0) continue;
                    void **slot = (void **)(uintptr_t)(section->addr + (uintptr_t)slide) + j;
                    if (amaran_patch_slot(slot, (void *)amaran_SecKeyGeneratePair)) patched = 1;
                }
            }
        }
        cursor += command->cmdsize;
    }
    if (patched) __atomic_store_n(&amaran_hook_ready, 1, __ATOMIC_RELEASE);
    return patched;
}

static void amaran_image_added(const struct mach_header *header, intptr_t slide) {
    amaran_patch_image(header, slide);
}

__attribute__((visibility("default")))
int amaran_ephemeral_key_hook_ready(void) {
    return (amaran_worker_mode() && __atomic_load_n(&amaran_hook_ready, __ATOMIC_ACQUIRE)) ? 1 : 0;
}

static OSStatus amaran_SecKeyGeneratePair(CFDictionaryRef parameters, SecKeyRef *public_key, SecKeyRef *private_key) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    if (!amaran_worker_mode()) return SecKeyGeneratePair(parameters, public_key, private_key);
    if (public_key == NULL || private_key == NULL) return errSecParam;
    *public_key = NULL;
    *private_key = NULL;
    if (amaran_vendor_request(parameters)) return amaran_ephemeral_pair(public_key, private_key);
    /* The legacy API is never reached from the worker: even explicit false was
       observed to return permanent keys. Unrecognized requests fail closed. */
    return errSecParam;
#pragma clang diagnostic pop
}

#ifndef AMARAN_LAUNCHER_TEST
static int configure(const char *resources, const char *name, const char *relative) {
    char path[PATH_MAX];
    int length = snprintf(path, sizeof(path), "%s/%s", resources, relative);
    if (length < 0 || (size_t)length >= sizeof(path)) return -1;
    return setenv(name, path, 1);
}

int main(int argc, char **argv) {
    /* Runtime imports must never mutate a code-signed application bundle. */
    Py_DontWriteBytecodeFlag = 1;
    if (setenv("PYTHONDONTWRITEBYTECODE", "1", 1)) return 1;
    if (amaran_worker_mode()) {
        _dyld_register_func_for_add_image(amaran_image_added);
        /* A new launcher claims the marker; the readiness function proves the patch. */
        if (setenv(AMARAN_SDK_READY_ENV, "1", 1)) return 1;
    }
    char raw[PATH_MAX], executable[PATH_MAX], resources[PATH_MAX];
    uint32_t size = sizeof(raw);
    if (_NSGetExecutablePath(raw, &size) != 0 || realpath(raw, executable) == NULL) {
        fputs("Cannot locate Glam's runtime.\n", stderr);
        return 1;
    }
    char *slash = strrchr(executable, '/');
    if (slash == NULL) return 1;
    *slash = '\0';
    int length = snprintf(raw, sizeof(raw), "%s/../Resources", executable);
    if (length < 0 || (size_t)length >= sizeof(raw)) return 1;
    if (realpath(raw, resources) == NULL) {
        /* The private background .app shares its containing app's resources. */
        length = snprintf(raw, sizeof(raw), "%s/../../../../Resources", executable);
        if (length >= 0 && (size_t)length < sizeof(raw) && realpath(raw, resources) != NULL) {
            /* Located the parent app's resource directory. */
        } else {
        fputs("Glam's bundled resources are missing.\n", stderr);
        return 1;
        }
    }
    if (configure(resources, "PYTHONHOME", "runtime") ||
        configure(resources, "PYTHONPATH", "backend") ||
        configure(resources, "AMARAN_SDK_PATH", "vendor/PyMeshSDK.so") ||
        configure(resources, "AMARAN_CATALOG_PATH", "catalog")) {
        fputs("Cannot configure Glam's runtime.\n", stderr);
        return 1;
    }
    /* Keep helper subprocesses on this executable, retaining its signed privacy identity. */
    length = snprintf(raw, sizeof(raw), "%s/amaran-engine", executable);
    if (length < 0 || (size_t)length >= sizeof(raw) || setenv("AMARAN_PYTHON", raw, 1)) return 1;
    const char *invocation = strrchr(argv[0], '/');
    invocation = invocation ? invocation + 1 : argv[0];
    int mcp = strcmp(invocation, "glam-mcp") == 0 || strcmp(invocation, "amaran-mcp") == 0;
    if (strcmp(invocation, "glam") == 0 || strcmp(invocation, "amaran-control") == 0 || mcp) {
        char **forwarded = calloc((size_t)argc + 3, sizeof(char *));
        if (!forwarded) return 1;
        forwarded[0] = raw;
        forwarded[1] = "-m";
        forwarded[2] = mcp ? "amaran_cli.mcp_server" : "amaran_cli.app_cli";
        for (int i = 1; i < argc; ++i) forwarded[i + 2] = argv[i];
        int result = Py_BytesMain(argc + 2, forwarded);
        free(forwarded);
        return result;
    }
    return Py_BytesMain(argc, argv);
}
#endif
