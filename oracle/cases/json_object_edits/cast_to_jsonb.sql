select (to_jsonb(a) - 'qty')::jsonb as doc from amounts a
