select jsonb_agg(to_jsonb(b) - 'qty') filter (where b.id is not null) as doc from amounts a left join amounts b on b.id = a.id + 1
