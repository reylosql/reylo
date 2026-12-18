select jsonb_build_object(
  'a', (select jsonb_build_object('xs', json_arrayagg(o.s::"varchar"("1"))) from (values (0)) v("1") where false),
  'b', (select jsonb_build_object('xs', json_agg_strict(o.s::"varchar"("1"))) from (values (0)) v("1") where false),
  'c', (select jsonb_build_object('xs', jsonb_agg_strict(o.s::"varchar"("1"))) from (values (0)) v("1") where false),
  'd', (select jsonb_build_object('xs', json_objectagg('x' : o.s::"varchar"("1"))) from (values (0)) v("1") where false)
) as doc from (values ('x'::text)) o(s)
