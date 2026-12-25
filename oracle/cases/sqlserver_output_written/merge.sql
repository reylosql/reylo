merge orgs t using src s on s.id = t.id when matched then update set note = 'x' when not matched then insert (id) values (s.id) output inserted.note;
