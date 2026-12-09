with i as (insert into roles (id, role) values (1, 'x') on conflict do nothing returning role) select (select role from i) as r
