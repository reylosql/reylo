insert into normalized (x, y, z) values (:x, :y, :z), (:other::nullable(bigint), :y, :z) returning norm, checked, shadowed
