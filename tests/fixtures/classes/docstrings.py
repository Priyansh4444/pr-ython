"""  First
	Tabbed
      deeper
    
  
    é last   
   """
print(repr(__doc__))
class A:
    """  x"""
class B:
    """One.

      a	b
     c
    """
class C:
    __doc__ = "set"
class D:
    "a"
    __doc__ = "b"
class E:
    f"x"
print([c.__doc__ for c in (A,B,C,D,E)])
