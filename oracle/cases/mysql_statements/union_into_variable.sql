select id from users where id = :id union select id from users where id = :id into @found
