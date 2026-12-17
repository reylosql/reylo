select json_object('total', sum(qty)) as o from sales group by store union all select json_object('total', sum(amt)) from sales group by store
