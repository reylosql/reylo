select jsonb_build_object('id', a.tag, 'x', a.cost) || jsonb_build_object('x', a.ok, 'id', a.id) as doc from amounts a
