import xml.etree.ElementTree as ET
import io
doc = '''<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<!-- top -->
<!DOCTYPE r>
<r xmlns="http://a/" xmlns:w="http://w/" w:z='1 &lt; 2' plain="a
b">text &amp; more<!-- c --> after<w:p id="1"><w:t>one</w:t>t1<w:t xml:space="preserve"> two </w:t></w:p>
  <q/><q a="x"><![CDATA[<raw> & ]]>&#233;&#x41;</q><w:p id="2" xmlns:w="http://other/"><w:t/></w:p>
  <list><i>1</i><i>2</i><i>3</i><j>2</j></list>
</r><?pi x?>
'''
r = ET.fromstring(doc)
ns = {'w': 'http://w/', '': 'http://a/', 'o': 'http://other/'}
print(r.tag, r.attrib, repr(r.text), len(r), r[0].tag, r[-1].tag, [c.tag for c in r])
for e in r.iter(): print(e.tag, e.attrib, repr(e.text), repr(e.tail))
print([e.text for e in r.iter('{http://w/}t')], list(r.itertext()))
for p in ('.//w:t', 'w:p', 'w:p/w:t', './/i', 'list/i[2]', "list/i[.='2']", './/i/..', './/*[@id]', ".//*[@id='2']", ".//*[@id!='2']",
          './/list[i]', ".//list[j='2']", 'q[@a]', '*', './/*', '.', 'list/*', './/{*}t', '{http://a/}*', './/o:p', 'nothing', 'list//j/../i'):
    print(p, [(e.tag, e.text) for e in r.findall(p, ns)], r.find(p, ns) is not None, repr(r.findtext(p, 'dflt', ns)))
for p in ('.//i[last()]', './/i[last()-1]', './/i[2]', './/list/i[last()-5]'): print(p, [e.text for e in ET.fromstring('<a><list><i>1</i><i>2</i></list><i>3</i></a>').findall(p)])
print(r.find('w:p', ns).get('id'), r[0].get('no'), r[0].get('no', 5), r[0].items(), r[0].keys())
print(ET.tostring(r)); print(ET.tostring(r, encoding='unicode')); print(ET.tostring(r[1], 'utf-8', xml_declaration=True))
t = ET.ElementTree(r); print(t.getroot() is r, len(t.findall('.//w:t', ns)), [e.tag for e in t.iter('nope')])
b = ET.Element('root', {'k': 'v"<'}, x='1'); c = ET.SubElement(b, 'c'); c.text = 'hi'; d = ET.SubElement(b, 'd', a='b'); ET.SubElement(d, 'e').tail = 'zz'
b.append(ET.Element('f')); b.insert(0, ET.Element('g')); b.remove(c); d.set('n', 'm')
print(ET.tostring(b, 'unicode')); ET.indent(b); print(ET.tostring(b, 'unicode')); print(ET.tostring(b, 'unicode', short_empty_elements=False))
import os, tempfile; x = os.path.join(tempfile.mkdtemp(), 'x.xml')
ET.ElementTree(b).write(x, encoding='utf-8', xml_declaration=True); print(open(x).read())
print([e.tag for e in ET.parse(x).getroot()], ET.parse(open(x, 'rb')).find('d').attrib)
try: ET.parse('/nope/x')
except FileNotFoundError as e: print(e)
print(b[0:2] == list(b)[:2], [x.tag for x in b.iterfind('*')], next(b.iter()).tag, next((x for x in b.iter() if x.tag == 'e'), None).tag)
