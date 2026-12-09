select (select role from (values ('x') limit 0) v (role)) as r
