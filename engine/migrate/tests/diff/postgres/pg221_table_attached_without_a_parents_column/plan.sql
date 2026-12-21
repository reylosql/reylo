alter table x add column n text;
alter table p attach partition x for values from (101) to (104);
