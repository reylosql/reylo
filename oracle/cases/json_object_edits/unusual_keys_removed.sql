select jsonb_build_object('__proto__', a.id, 'constructor', a.tag, 'x/~y', 1, 'k', a.note) - '__proto__' - 'x/~y' as doc from amounts a
