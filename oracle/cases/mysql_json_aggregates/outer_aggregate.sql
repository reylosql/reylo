select json_object('top', (select max(u.id) from sales limit 1)) as o from stores u where u.id < 0
