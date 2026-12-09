with changed as (update gen_cpar set x = :x returning x) insert into gen_par (x) select 1 from changed
