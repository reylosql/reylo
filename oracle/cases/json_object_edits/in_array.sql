select jsonb_build_array(to_jsonb(a) - 'qty', a.cost) as doc from amounts a
