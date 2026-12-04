.globl _start
.text
_start:
  xor %edi,%edi
  mov $60,%eax
  syscall
.section .note.GNU-stack,"",@progbits
