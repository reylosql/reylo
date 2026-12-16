select sum(id) as s, avg(id) as a, min(id) as lo, max(id) as hi, bool_and(id > 0) as every, array_agg(id) as ids, json_agg(id) as j, jsonb_agg(id) as jb from customers having count(*) > 0
