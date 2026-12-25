import struct


def attempt(*given):
    room = bytearray(b"abcdefghij")
    try:
        print(struct.pack_into(*[room if value is ... else value for value in given]), room)
    except Exception as error:
        print(type(error).__name__, error, room)


for given in [
    ("<I",...,2,7,),
    ("<I",...,-4,7,),
    ("<I",...,-3,7,),
    ("<I",...,-30,7,),
    ("<I",...,8,7,),
    ("<I",...,2,),
    ("<I",...,),
    ("<I",),
    ("<I",b"abcd",0,7,),
    ("<I",...,"x",7,),
    ("<I",...,0,"x",),
    ("<I",...,0,1<<40,),
    ("<HxxH",...,1,1,2,),
    ("<HH",...,1,1,"a",),
    ("<I",[1],0,7,),
    ("<I",...,1.5,7,),
    ("",...,3,),
    ("",...,30,),
    ("<I",...,True,7,),
]:
    attempt(*given)

room = bytearray(64)
for index in range(8):
    struct.pack_into("<HxxI", room, index * 8, index, index * 1000)
print(room)
print([struct.unpack_from("<HxxI", room, index * 8) for index in range(8)])
print([pair for pair in struct.iter_unpack(">I", room[:16])], struct.unpack("<2H", bytearray(b"abcd")))
