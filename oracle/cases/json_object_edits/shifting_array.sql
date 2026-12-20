select json_array(to_jsonb(a) - 'qty', a.note absent on null) as doc from amounts a
