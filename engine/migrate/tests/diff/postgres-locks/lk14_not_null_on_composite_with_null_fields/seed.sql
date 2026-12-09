-- every value holds a null field, and none is null: set not null takes them all
insert into users select g, row(case when g % 2 = 0 then g end, null)::pair from generate_series(1, 3000000) g;
