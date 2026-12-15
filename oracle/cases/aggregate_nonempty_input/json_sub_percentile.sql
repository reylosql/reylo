select json_build_object('median', (select percentile_cont(0.5) within group (order by x) from (values (1.0), (2.0)) v (x) where x > 5)) as j
