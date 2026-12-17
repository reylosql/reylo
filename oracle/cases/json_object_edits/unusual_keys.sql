select (to_jsonb(a) - 'qty' - 'cost') || jsonb_build_object('__proto__', a.cost, 'constructor', a.id, 'a/b', a.ok, 'a~b', a.tag, '', 1, '32', true) as doc from amounts a
