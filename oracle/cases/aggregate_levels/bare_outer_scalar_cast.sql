select (select count(name) from (select (select nullif('a', 'b')::name)) p where false) as n from users
