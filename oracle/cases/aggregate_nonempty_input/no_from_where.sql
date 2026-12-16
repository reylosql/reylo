select json_agg(1) as j, sum(1) as s, array_agg(1) as a from (select 1) x where :keep::bool
