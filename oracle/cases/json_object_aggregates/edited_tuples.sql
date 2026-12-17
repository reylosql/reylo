select jsonb_build_object(
  'by_tag', jsonb_object_agg(tag, jsonb_build_array(to_jsonb(i) - 'qty', i.cost)),
  'short', json_object_agg(tag, json_array(to_jsonb(i) - 'qty', i.note absent on null)),
  'total', jsonb_build_object('cost', sum(i.cost)) - 'qty'
) as doc from items i
