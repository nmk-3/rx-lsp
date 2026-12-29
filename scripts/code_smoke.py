# Native stdio verification; no language runtime used.
import sys
import json
import benchmark as bench
from benchmark import Client

samples={
'rust':('fn add(a: i32, b: i32) -> i32 {\n a+b\n}\nfn main() {\n add(§1,2);\n}', 'fn bad() {'),
'python':('def add(a,b):\n    return a+b\n\nadd(§1,2)\n','x = ('),
'javascript':('function add(a,b) {\n return a+b;\n}\nadd(§1,2);','function bad(){'),
'typescript':('function add(a: number,b: number): number {\n return a+b;\n}\nadd(§1,2);','function bad(){'),
'c':('int add(int a,int b) {\n return a+b;\n}\nint main(void){\n return add(§1,2);\n}','int bad(void){'),
'cpp':('int add(int a,int b) {\n return a+b;\n}\nint main(){\n return add(§1,2);\n}','int bad(){'),
'go':('package p\nfunc add(a,b int) int {\n return a+b\n}\nfunc main(){\n add(§1,2)\n}','package p\nfunc bad(){'),
'java':('class C {\n int add(int a,int b){\n return a+b;\n }\n int f(){\n return add(§1,2);\n }\n}','class Bad {'),
'csharp':('class C {\n int Add(int a,int b){\n return a+b;\n }\n int F(){\n return Add(§1,2);\n }\n}','class Bad {'),
'php':('<?php function add($a,$b){\n return $a+$b;\n}\nadd(§1,2);','<?php function bad(){'),
'ruby':('def add(a,b)\n a+b\nend\nadd(§1,2)\n','x = ('),
'swift':('func add(_ a: Int,_ b: Int) -> Int {\n return a+b\n}\nlet v = add(§1,2)\n','func bad(){'),
'kotlin':('fun add(a: Int,b: Int): Int {\n return a+b\n}\nval v = add(§1,2)\n','fun bad(){'),
'bash':('add() {\n local a=1\n echo "$a"\n}\n§add\n','f() {\n echo hi'),
'lua':('local function add(a,b)\n return a+b\nend\nadd(§1,2)\n','local x = ('),
'html':('<main>\n<script>\nfunction add(a,b) {\n return a+b;\n}\nadd(§1,2);\n</script>\n</main>','<script>f(</script>'),
'css':('.cold {\n color: red;\n}\n.co§ {\n color: blue;\n}', '.bad {'),
'json':('{\n "value": 1,\n "nest": {\n  "more": 3\n }\n}§','{"bad": [1,2}'),
}
def position(text,at):
 s=text[:at]; return {'line':s.count('\n'),'character':len(s.rsplit('\n',1)[-1].encode('utf-16-le'))//2}
for lang,(marked,bad) in samples.items():
 offset=marked.index('§');text=marked.replace('§','')
 with Client([sys.argv[1]]) as c:
  d=c.open(lang,text); assert not d,(lang,d)
  uri=bench.URI
  def ask(m,at=None):
   p={'textDocument':{'uri':uri}}
   if at is not None:p['position']=position(text,at)
   return c.request('textDocument/'+m,p)
  folds=ask('foldingRange')
  assert isinstance(folds,list) and folds,(lang,'fold',folds)
  outline=ask('documentSymbol')
  assert isinstance(outline,list) and outline,(lang,'outline',outline)
  result={'lang':lang,'folds':len(folds),'outline':len(outline)}
  if lang not in ('bash','css','json'):
   sig=ask('signatureHelp',offset)
   assert sig and sig['signatures'],(lang,'signature',sig)
   result['signature']=sig['signatures'][0]['label']
  if lang!='json':
   if lang not in ('bash','css'):
    name='Add' if lang=='csharp' else 'add'
    start=text.rfind(name,0,offset)
    assert start>=0
    point=start+1
   else:
    name='add' if lang=='bash' else '.cold'
    point=offset+1 if lang=='bash' else offset
   items=ask('completion',point)
   labels=[x['label'] for x in items['items']]
   assert name in labels,(lang,'completion',name,labels[:12])
   result['completion']=name
  d=c.change([{'text':bad}])
  result['malformed_diagnostics']=len(d)
  assert d,(lang,'brackets',d)
  assert not c.change([{'text':text}]),lang
  c.close()
  print(json.dumps(result,ensure_ascii=False),flush=True)
