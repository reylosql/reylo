select json_object('paid', coalesce(sum(amt), 0), 'total', ifnull(sum(qty), 0)) as o from sales group by store
