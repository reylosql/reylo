-- loses data: t.n
-- loses data: t0.n
alter table t detach partition t1;
alter table t drop column n;
