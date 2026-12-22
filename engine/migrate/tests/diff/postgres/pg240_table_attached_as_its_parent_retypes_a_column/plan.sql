alter table p alter column c type timestamp without time zone;
alter table x alter column c type timestamp without time zone;
alter table p attach partition x for values in (1);
