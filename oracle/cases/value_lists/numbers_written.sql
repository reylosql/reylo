select n from (select '007'::int4 as n union all select 8 union all select '-0'::int4) x where n in (7, 8, 0)
