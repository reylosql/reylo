-- = ANY and IN (subquery) narrow the tested value as IN (list) does; ALL and NOT IN hold of NULL over no element.
create table t (a text, b text);
