select max(1) as m, json_agg(1) as j union all select max(id), json_agg(id) from customers having count(*) > 0
