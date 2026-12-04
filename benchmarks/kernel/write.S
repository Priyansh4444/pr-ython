.globl _start
.text
_start:
  mov $1,%eax
  mov %eax,%edi
  lea msg(%rip),%rsi
  mov $3,%edx
  syscall
  xor %edi,%edi
  cmp $3,%eax
  setne %dil
  mov $60,%eax
  syscall
.section .rodata
msg: .ascii "ok\n"
.section .note.GNU-stack,"",@progbits
