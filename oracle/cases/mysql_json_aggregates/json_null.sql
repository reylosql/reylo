select json_object('d', max(doc)) as o from sales group by store
