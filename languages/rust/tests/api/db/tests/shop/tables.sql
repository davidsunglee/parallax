-- The shop the usage guide works on, made anew each time this script runs.
drop schema if exists shop cascade;
create schema shop;

create table shop.customer (
    id bigint not null primary key,
    name varchar(100) not null,
    email text,
    address jsonb
);
create unique index customer_email on shop.customer (email);

-- Each value of the sequence stands for a block of 50 keys.
create sequence shop.order_id as bigint
    increment by 50 minvalue -9223372036854775808 start with 1000 no cycle;

create table shop.orders (
    id bigint not null primary key,
    customer_id bigint not null,
    status varchar(20) not null,
    total numeric(10, 2) not null,
    placed_at timestamptz not null,
    note text,
    version bigint not null
);

create table shop.order_line (
    id bigint not null primary key,
    order_id bigint not null,
    line_no integer not null,
    product text not null,
    quantity integer not null
);

create table shop.payment (
    id bigint not null primary key,
    kind varchar(32) not null,
    order_id bigint not null,
    amount numeric(10, 2) not null,
    reference text,
    last_four text
);

-- Lets the exclusion below compare the text of a key.
create extension if not exists btree_gist;

-- Parallax derives the names of a temporal table's constraints, and
-- recognizes the exclusion by its name.
create table shop.price (
    sku text not null,
    amount numeric(10, 2) not null,
    from_z timestamptz not null,
    thru_z timestamptz not null,
    in_z timestamptz not null,
    out_z timestamptz not null,
    constraint pxc_pk_price_1c789e673883531d9befd24cec3eea8d
        primary key (sku, out_z, thru_z),
    constraint pxc_valid_price_8a05398a3d352071a10cc955e054cd68
        check (from_z < thru_z),
    constraint pxc_tx_price_f75f8b4f819d71e5cb2059247dede144
        check (in_z < out_z),
    constraint pxc_excl_price_1116682b8f2c30b245e8e374d83f8e86
        exclude using gist (
            sku with =,
            tstzrange(from_z, thru_z) with &&,
            tstzrange(in_z, out_z) with &&
        )
);

insert into shop.customer (id, name, email, address) values
    (1, 'Ada Lovelace', 'ada@example.com',
     '{"street": "12 St James Square", "city": "London", "postcode": "SW1Y 4JH"}'),
    (2, 'Grace Hopper', 'grace@example.com',
     '{"street": "3 Wall Street", "city": "New York", "postcode": null}'),
    (3, 'Alan Turing', null, null);

insert into shop.orders (id, customer_id, status, total, placed_at, note, version) values
    (1, 1, 'open', 120.00, '2026-03-02 09:00Z', null, 1),
    (2, 1, 'shipped', 35.50, '2026-02-10 14:30Z', null, 1),
    (3, 2, 'open', 80.00, '2026-03-05 11:15Z', 'gift', 1);

insert into shop.order_line (id, order_id, line_no, product, quantity) values
    (10, 1, 1, 'notebook', 8),
    (11, 1, 2, 'pen', 10),
    (20, 2, 1, 'ink', 1),
    (30, 3, 1, 'lamp', 1);

insert into shop.payment (id, kind, order_id, amount, reference, last_four) values
    (1, 'card', 2, 35.50, null, '4242'),
    (2, 'transfer', 3, 20.00, 'REF-7', null);

-- A notebook costs 10.00 from January. On 15 February the shop recorded that it
-- costs 12.50 from April.
insert into shop.price (sku, amount, from_z, thru_z, in_z, out_z) values
    ('notebook', 10.00, '2026-01-01Z', 'infinity', '2025-12-01Z', '2026-02-15Z'),
    ('notebook', 10.00, '2026-01-01Z', '2026-04-01Z', '2026-02-15Z', 'infinity'),
    ('notebook', 12.50, '2026-04-01Z', 'infinity', '2026-02-15Z', 'infinity');
