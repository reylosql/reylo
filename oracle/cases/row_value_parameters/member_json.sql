select input.docs, input.raws from :input::row(docs jsonb[], raws json[] not null) as input
