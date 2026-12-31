select r.id, r.tag, r.pad, r.nick, r.label, r.flag, r.tags, r.shelf
from :shelves::rows(id int not null, tag code not null, pad char(4), nick varchar(4), label name, flag "char", tags varchar(4)[], shelf shelf) r
order by r.id
