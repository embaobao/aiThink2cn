"""AST 自查:函数体里引用了但模块里未定义的全局名、以及占位标记。运行:.venv/bin/python checks/astcheck.py <file>
"""
import ast, builtins, sys
src = open(sys.argv[1], encoding='utf-8').read()
tree = ast.parse(src)
defined = set(dir(builtins))
for node in tree.body:  # 模块级赋值 / 函数 / 类 / import
    if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
        defined.add(node.name)
    elif isinstance(node, (ast.Import, ast.ImportFrom)):
        for a in node.names: defined.add((a.asname or a.name).split('.')[0])
    elif isinstance(node, (ast.Assign, ast.AnnAssign)):
        targets = node.targets if isinstance(node, ast.Assign) else [node.target]
        for t in targets:
            for n in ast.walk(t):
                if isinstance(n, ast.Name): defined.add(n.id)
def walk_scope(fn, locals_in):
    """fn 自己 + 嵌套函数:嵌套函数能看到外层函数的局部名(闭包)。"""
    local = set(locals_in) | {a.arg for a in fn.args.args + fn.args.kwonlyargs + fn.args.posonlyargs}
    if getattr(fn.args, 'vararg', None): local.add(fn.args.vararg.arg)
    if getattr(fn.args, 'kwarg', None): local.add(fn.args.kwarg.arg)
    for n in ast.walk(fn):
        if isinstance(n, ast.Name) and isinstance(n.ctx, (ast.Store, ast.Del)): local.add(n.id)
        elif isinstance(n, (ast.Import, ast.ImportFrom)):
            for a in n.names: local.add((a.asname or a.name).split('.')[0])
        elif isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)): local.add(n.name)
        elif isinstance(n, ast.ExceptHandler) and n.name: local.add(n.name)
        elif isinstance(n, (ast.comprehension,)):
            for t in ast.walk(n.target):
                if isinstance(t, ast.Name): local.add(t.id)
        elif isinstance(n, ast.Name) and isinstance(n.ctx, ast.Store):
            local.add(n.id)
    yield fn, local
    for n in ast.walk(fn):
        if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)) and n is not fn:
            yield from walk_scope(n, local)
missing = {}
for fn in [n for n in ast.walk(tree) if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda))]:
    pass
def own_nodes(fn):
    """只走 fn 自己的语句,不跨进嵌套函数 / Lambda(它们各自成作用域)。"""
    stack = list(ast.iter_child_nodes(fn))
    while stack:
        n = stack.pop()
        if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)) and n is not fn.args:
            if getattr(n, 'args', None) is not None and isinstance(n, ast.Lambda): stack.append(n.args)
            continue
        yield n
        stack.extend(ast.iter_child_nodes(n))
for top in [n for n in tree.body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))]:
    for f, local in walk_scope(top, set()):
        for n in own_nodes(f):
            if isinstance(n, ast.Name) and isinstance(n.ctx, ast.Load) and n.id not in local and n.id not in defined:
                missing.setdefault(n.id, []).append(n.lineno)
for name, lines in sorted(missing.items()):
    print(f'UNDEFINED {name} at lines {lines}')
print('undefined globals:', len(missing))
import io, tokenize
_code_only = tokenize.untokenize(tok._replace(string='') if tok.type in (tokenize.STRING, tokenize.COMMENT) else tok for tok in tokenize.generate_tokens(io.StringIO(src).readline))
bad = [l for l in _code_only.split('\n') if any(k in l for k in ('NotImplementedError', 'TODO', 'if False else', 'pass  #', 'PLACEHOLDER_ARG'))]
bad += [l for l in src.split('\n') if '# placeholder' in l or 'PLACEHOLDER_ARG' in l]
print('placeholder lines:', bad)
sys.exit(1 if missing or bad else 0)
