select sum(id) as s, json_agg(id) as j from customers having not count(*) > 0
