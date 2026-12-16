select sum(id) as s, json_agg(id) as j from customers having 0 < count(id)
