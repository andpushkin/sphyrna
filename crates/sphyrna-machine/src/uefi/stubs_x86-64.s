# What the firmware has in the guest. The bytes of it are `STUBS` in mod.rs:
#   x86_64-linux-gnu-as stubs.s -o stubs.o && x86_64-linux-gnu-objdump -d stubs.o
.intel_syntax noprefix
common: mov r10d, 0x11223344  # where the arguments go: set when the firmware starts
 mov [r10], rax
 mov [r10+8], rcx
 mov [r10+16], rdx
 mov [r10+24], r8
 mov [r10+32], r9
 mov [r10+40], rsp
 mov edx, 0x5e0
 out dx, eax
 mov rax, [r10+48]
 mov rcx, [r10+8]
 mov rdx, [r10+16]
 mov rsp, [r10+40]
 jmp [r10+56]
call: push rbx
 push rbp
 push rdi
 push rsi
 push r12
 push r13
 push r14
 push r15
 sub rsp, 0x28
 call [r10+64]
after: add rsp, 0x28
 pop r15
 pop r14
 pop r13
 pop r12
 pop rsi
 pop rdi
 pop rbp
 pop rbx
 mov rcx, rax
 mov eax, 151
 jmp common
back: ret
