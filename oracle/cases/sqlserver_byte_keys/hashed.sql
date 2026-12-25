select id from tokens where hash = hashbytes('SHA2_256', cast(:token as varchar(max)))
