alter table x alter column id drop identity;
alter table p attach partition x for values from (1) to (4);
