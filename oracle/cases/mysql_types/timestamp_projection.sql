select id, ts > :p as recent from everything where ts > :p or at is null
