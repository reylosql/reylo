-- file 1 of 2
create unique index concurrently k on t ("a)b") include ("c(d") with (fillfactor = 70);
-- file 2 of 2
alter table t add constraint k unique using index k;
