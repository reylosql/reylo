select jsonb_build_object(
  'by_tag', jsonb_object_agg(tag, jsonb_build_array(to_jsonb(i) - 'qty', i.cost)),
  'total', jsonb_build_object('cost', sum(i.cost)) - 'qty'
) as doc from items i
