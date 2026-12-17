merge into users u using other s on u.id = s.id
when matched then update set nick = :edited
when not matched then insert (id, name, nick) values (s.id, :name, :added)
returning u.id
