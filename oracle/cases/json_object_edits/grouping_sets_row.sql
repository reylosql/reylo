select to_jsonb(a) - 'qty' as doc from amounts a group by grouping sets ((a), ())
