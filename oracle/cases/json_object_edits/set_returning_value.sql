select jsonb_build_object('n', generate_series(1, 2)) || (to_jsonb(a) - 'qty') as doc from amounts a
