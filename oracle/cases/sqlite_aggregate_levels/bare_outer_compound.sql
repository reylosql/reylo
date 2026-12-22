select (select (select group_concat(name) from posts) from comments union select 'x' order by 1) as n from users
