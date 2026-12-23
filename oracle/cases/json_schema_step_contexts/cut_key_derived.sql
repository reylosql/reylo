select d -> 0 as a, d ->> -1 as b, d[0] as c, d #>> '{0}' as e from (select doc -> 'name'::varchar(1) as d from docs) s
