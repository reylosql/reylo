select json_object('running', sum(sum(qty)) over (order by store), 'own', sum(qty)) as o from sales group by store
