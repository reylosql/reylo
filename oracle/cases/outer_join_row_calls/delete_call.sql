delete from payments p where p.fkp is not null returning p.fkp as value
