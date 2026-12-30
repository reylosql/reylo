select f.item from (select json_object('kind', 'post') as item from posts union all select prefs from users) f
