select to_jsonb(a) - 'qty' as doc from amounts a (renamed) tablesample system (100)
