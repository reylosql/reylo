select name, json_object('name', name, 'n', count(*), 'top', max(score)) as doc from users group by 1
