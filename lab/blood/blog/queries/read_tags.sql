select r.tag, r.tags from :rows::rows(tag code not null, tags code[] not null) r
