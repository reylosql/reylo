select json_object('value', sum(qty * 2 + 1), 'next', max(qty) + 1) as o from sales group by store
