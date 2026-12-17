select jsonb_build_object('cost', a.note, 'extra', a.qty) || (to_jsonb(a) - 'qty') as doc from amounts a
