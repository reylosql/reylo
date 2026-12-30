select u.id, (select json_object('big', x.big, 'next', (select y.big from users y where y.id = x.id + 1)) from users x where x.id = u.id) as o from users u
