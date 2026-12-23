"""Generate names.blood: every identifier the runtime knows by number.

Keywords come first, so that `sym < KEYWORDS` tells one."""
import sys, pathlib
KEYWORDS = "False None True and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield".split()
NAMES = """
print len range int float str bool list tuple dict set frozenset bytes object type
abs all any ascii bin callable chr delattr dir divmod enumerate eval exec filter format getattr globals hasattr hash
hex id input isinstance issubclass iter locals map max min next oct open ord pow repr reversed round
setattr slice sorted sum super vars zip staticmethod classmethod property
NotImplemented Ellipsis
append extend insert remove pop clear index count sort reverse copy
get keys values items setdefault update popitem fromkeys move_to_end most_common elements subtract total
add discard union intersection difference symmetric_difference issubset issuperset isdisjoint
intersection_update difference_update symmetric_difference_update
join split rsplit splitlines strip lstrip rstrip lower upper title capitalize swapcase casefold startswith endswith
find rfind rindex replace center ljust rjust zfill isdigit isalpha isalnum isspace isupper islower isidentifier
isdecimal isnumeric istitle isascii isprintable partition rpartition encode decode expandtabs removeprefix removesuffix format_map
translate maketrans
bit_length bit_count to_bytes from_bytes is_integer as_integer_ratio conjugate real imag numerator denominator hex_ fromhex
__init__ __repr__ __str__ __eq__ __ne__ __lt__ __le__ __gt__ __ge__ __hash__ __bool__ __len__ __getitem__ __setitem__
__delitem__ __contains__ __iter__ __next__ __call__ __add__ __radd__ __sub__ __rsub__ __mul__ __rmul__ __truediv__ __rtruediv__
__floordiv__ __rfloordiv__ __mod__ __rmod__ __pow__ __rpow__ __lshift__ __rlshift__ __rshift__ __rrshift__ __and__ __rand__ __or__ __ror__
__xor__ __rxor__ __matmul__ __rmatmul__ __neg__ __pos__ __invert__ __abs__ __iadd__ __isub__ __imul__ __itruediv__ __ifloordiv__ __imod__
__ipow__ __ilshift__ __irshift__ __iand__ __ior__ __ixor__ __imatmul__ __enter__ __exit__ __getattr__ __getattribute__ __setattr__ __delattr__ __new__
__del__ __format__ __int__ __float__ __index__ __reversed__ __missing__ __name__ __qualname__ __class__ __dict__ __doc__ __module__
__file__ __main__ __slots__ __init_subclass__ __set_name__ __get__ __set__ __class_getitem__ __bases__ __mro__ __self__ __func__ __wrapped__
__cause__ __context__ __traceback__ __notes__ __suppress_context__ __hash_none__ __annotations__ __match_args__ __round__ __bytes__ __subclasshook__ __instancecheck__
__defaults__ __code__ __closure__ __debug__ __import__ __all__ __builtins__ __version__ __spec__ __complex__ __prepare__ __length_hint__ __trunc__ __floor__ __ceil__ __divmod__ __rdivmod__ __sizeof__ __reduce__ __copy__ __deepcopy__ __post_init__
args with_traceback add_note code value errno strerror filename msg pos lineno colno doc
sep end file flush key default reverse_ start stop step strict initial maxsplit keepends tabsize encoding errors sort_keys indent
ensure_ascii separators allow_nan skipkeys cls object_hook parse_float parse_int parse_constant object_pairs_hook
sys json math collections os path re time random itertools functools string
argv stdin stdout stderr exit maxsize version version_info platform setrecursionlimit getrecursionlimit stdlib_module_names intern
dumps loads dump load JSONDecodeError
Counter defaultdict OrderedDict deque namedtuple default_factory
sqrt floor ceil exp log log2 log10 sin cos tan asin acos atan atan2 pi e inf nan tau fabs fmod gcd lcm isnan isinf isfinite hypot factorial trunc isqrt comb perm degrees radians copysign prod isclose modf
write read readline readlines writelines close closed name mode seek tell readable writable seekable buffer
exists isfile isdir basename dirname splitext getsize abspath remove_ getcwd environ listdir mkdir makedirs unlink rmdir linesep getenv isabs normpath expanduser rename
chain repeat product accumulate islice takewhile dropwhile zip_longest groupby permutations combinations from_iterable cycle starmap
reduce partial lru_cache wraps cache cmp_to_key
ascii_lowercase ascii_uppercase ascii_letters digits hexdigits octdigits punctuation whitespace printable
appendleft popleft extendleft rotate maxlen
match search fullmatch sub subn findall finditer compile escape
self perf_counter monotonic perf_counter_ns time_ns sleep process_time
BaseException Exception ArithmeticError AssertionError AttributeError BlockingIOError BufferError BrokenPipeError ChildProcessError
ConnectionError EOFError EnvironmentError FileExistsError FileNotFoundError FloatingPointError GeneratorExit IOError ImportError IndentationError IndexError
InterruptedError IsADirectoryError KeyError KeyboardInterrupt LookupError MemoryError ModuleNotFoundError NameError NotADirectoryError NotImplementedError OSError
OverflowError PermissionError ProcessLookupError RecursionError ReferenceError RuntimeError StopIteration StopAsyncIteration SyntaxError SystemError SystemExit TabError
TimeoutError TypeError UnboundLocalError UnicodeDecodeError UnicodeEncodeError UnicodeError ValueError ZeroDivisionError
BaseExceptionGroup ExceptionGroup Warning UserWarning DeprecationWarning RuntimeWarning SyntaxWarning FutureWarning ImportWarning UnicodeWarning BytesWarning ResourceWarning
PendingDeprecationWarning EncodingWarning
bytearray memoryview complex compile_ breakpoint help copyright credits license aiter anext
send throw NoneType function generator method builtin_function_or_method module
Any List Dict Set Tuple Optional Union Callable Iterable Iterator Generator Sequence Mapping TypeVar Generic Protocol NamedTuple Final Literal ClassVar InitVar cast
main <lambda> default_ frozen order init eq unsafe_hash slots kw_only make_dataclass asdict astuple replace_ fields
last ndigits base obj iterable fillvalue func fsum dist cbrt times mode_ newline errors_ separators_ getpid urandom sha256 default_factory2 repeat2 roundtrip
other abc ABC abstractmethod dataclasses dataclass field typing annotations __future__ setter getter deleter fset fget fdel
""".split()
def const(name):
    if name.startswith("__") and name.endswith("__"):
        return "D_" + name.strip("_").upper()
    if name == "<lambda>": return "S_LAMBDA"
    return "S_" + name.upper().strip("_") if name not in KEYWORDS else "K_" + name.upper()
seen, out, used = [], [], {}
ALIAS = {"compile_": None, "mode_": None, "errors_": None, "separators_": None, "default_factory2": None, "repeat2": None, "roundtrip": None, "getpid": None, "urandom": None, "sha256": None,  "default_": None, "replace_": None, "remove_": None, "reverse_": None, "hex_": None}
for name in KEYWORDS + NAMES:
    if name in ALIAS or name in seen: continue
    c = const(name)
    # e.g. `counter` and `Counter`
    while c in used: c += "2"
    used[c] = name; seen.append(name); out.append(c)
lines = ["/// Generated by tools/gen_names.py: identifiers the runtime knows by number.", "namespace pryblood", ""]
lines.append(f"pub const KEYWORDS: u32 = {len(KEYWORDS)}")
lines.append(f"pub const KNOWN: u64 = {len(seen)}")
for i, c in enumerate(out): lines.append(f"pub const {c}: u32 = {i}")
lines.append(f"pub const NAMES: [str; {len(seen)}] = [")
for n in seen: lines.append(f'    "{n}",')
lines.append("]")
pathlib.Path(__file__).parent.parent.joinpath("names.blood").write_text("\n".join(lines) + "\n")
print(len(seen))
