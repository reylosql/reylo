with changed as (update gen_cpar set x = :y returning x) insert into gen_cpar (x) values (:x)
