select jsonb_agg(to_jsonb(a) - 'qty') over (partition by a.bucket order by a.id) as doc from amounts a
