update users set email = :email::nullable(varchar(40)) where id = :id and email <> :email::nullable(varchar(40))
