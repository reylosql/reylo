select to_jsonb(a) - 'qty' as doc from amounts a union all select to_jsonb(a) - 'cost' from amounts a
