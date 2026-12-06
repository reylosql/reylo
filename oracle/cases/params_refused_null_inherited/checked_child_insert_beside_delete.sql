with removed as (delete from gen_cpar where x = 'present' returning x) insert into gen_cpar (x) values (:x)
