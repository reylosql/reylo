select jsonb_build_object('k', $1::int) || (to_jsonb(a) - 'qty') as doc from amounts a
