select sum(id) as s, json_agg(id) as j from customers having count(*) > 0 or sum(id) is null
