select jsonb_build_object('report', jsonb_build_object(
  'cost', sum(cost),
  'by_tag', jsonb_object_agg(tag, jsonb_build_object('n', 1, 'n', 2)),
  'list', jsonb_build_array(jsonb_build_object('n', 1, 'n', 2))
)) - 'unused' as doc from items
