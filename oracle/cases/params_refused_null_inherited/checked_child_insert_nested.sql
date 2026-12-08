with inserted as (insert into gen_cpar (x) values (:x) returning x) select x from inserted
