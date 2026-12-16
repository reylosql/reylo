select array_agg(id) filter (where id > 0) as a, json_agg(id) filter (where false) as j, sum(id) filter (where tier > 1) as s from customers having count(*) > 0
