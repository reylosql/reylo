with i as (insert into roles (role) values ('x') returning role) select (select role from i) as r
