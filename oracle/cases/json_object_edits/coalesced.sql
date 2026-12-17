select coalesce(to_jsonb(b) - 'qty', '{}') as doc from amounts a left join amounts b on b.id = a.id + 1
