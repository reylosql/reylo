select jsonb_agg(to_jsonb(a) - 'qty' order by a.id) as doc from amounts a
