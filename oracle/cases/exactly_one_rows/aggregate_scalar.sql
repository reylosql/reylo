select (select count(*) from roles) as n, (select max(role) from roles) as m
