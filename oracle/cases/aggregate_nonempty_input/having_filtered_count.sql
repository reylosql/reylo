select sum(id) as s, json_agg(id) as j from customers having count(*) filter (where tier > 1) > 0
