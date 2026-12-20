select json_object_agg(tag, json_array(to_jsonb(i) - 'qty', i.note absent on null)) as doc from items i
