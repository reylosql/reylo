select json_object('p', max(cast(:p as signed)), 'total', sum(qty)) as o from sales group by store
