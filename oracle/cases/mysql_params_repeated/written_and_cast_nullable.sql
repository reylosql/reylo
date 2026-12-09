update users set email = :email where id = :id and email <> :email::nullable(varchar(40))
