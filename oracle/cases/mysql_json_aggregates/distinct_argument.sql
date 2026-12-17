select json_object('kinds', sum(distinct qty), 'paid', max(distinct amt)) as o from sales group by store
