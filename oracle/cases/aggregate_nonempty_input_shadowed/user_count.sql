select sum(id) as s, json_agg(id) as j, array_agg(id) as a from customers having count(label) > 0
