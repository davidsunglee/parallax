create schema shop;

create table shop.customer (
    id bigint primary key,
    name varchar(100) not null,
    email text
);

insert into shop.customer (id, name, email)
values (1, 'Ada Lovelace', 'ada@example.com');
