select json_build_object(
  'a', (select array_agg(x) from (values (1)) v (x) where x > 5),
  'every', (select bool_and(x > 0) from (values (1)) v (x) where x > 5),
  'either', (select coalesce(max(x), min(x)) from (values (1)) v (x) where x > 5),
  'next', (select max(x) + 1 from (values (1)) v (x) where x > 5),
  'o', (select jsonb_object_agg(x, x) from (values (1)) v (x) where x > 5),
  'median', (select percentile_cont(0.5) within group (order by x) from (values (1.0)) v (x) where x > 5),
  'names', (select string_agg(x, ',') from (values ('a')) v (x) where x = 'z')
) as j
