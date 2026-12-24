select d.id from dts d join dts e on e.id = d.id where e.dt = :day and d.d = :day
