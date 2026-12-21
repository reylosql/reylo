select id from users where exists (select (select group_concat(name) from posts) from comments union select 1)
