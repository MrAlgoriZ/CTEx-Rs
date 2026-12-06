from typing import List

from fastapi import FastAPI
from pydantic import BaseModel

from ccxt_requests.requests import create_exchange
from utils.crypto import PRIVATE_KEY, PUBLIC_KEY, encode_key
from utils.errors import error, success

app = FastAPI()


class ExchangeRequests(BaseModel):
    exchange_name: str


class FetchRequests(BaseModel):
    exchange_name: str
    symbol: str


class FetchMarketsRequests(BaseModel):
    exchange_name: str


class FetchTickersRequests(BaseModel):
    exchange_name: str
    symbols: List[str]


class FetchOHLCVRequests(BaseModel):
    exchange_name: str
    symbol: str
    timeframe: str
    limit: int


class FetchOrderBookRequests(BaseModel):
    exchange_name: str
    symbol: str
    limit: int | None


class TestKeyRequest(BaseModel):
    message: str


@app.get("/")
async def cmd():
    return success("CTEx's Python ccxt microservice")


@app.get("/key")
async def cmd_key():
    return success(data=PUBLIC_KEY)


@app.post("/exchange/create")
async def cmd_create_exchange(item: ExchangeRequests):
    exchange = await create_exchange(
        exchange_name=item.exchange_name, user_settings={"enableRateLimit": True}
    )
    if exchange is None:
        return error(f'Exchange "{item.exchange_name}" is not supported yet!')
    return success(
        data="",
        message=f'Exchange "{item.exchange_name}" has been successfully created!',
    )


@app.post("/exchange/fetch/ohlcv")
async def cmd_fetch_ohlcv(item: FetchOHLCVRequests):
    exchange = await create_exchange(
        exchange_name=item.exchange_name, user_settings={"enableRateLimit": True}
    )
    if exchange is None:
        return error(f'Exchange "{item.exchange_name}" is not supported yet!')
    if item.timeframe not in exchange.timeframes:
        return error(
            f'Timeframe "{item.timeframe}" is not supported for exchange "{item.exchange_name}"!'
        )
    try:
        ohlcv = await exchange.fetch_ohlcv(
            symbol=item.symbol, timeframe=item.timeframe, limit=item.limit
        )
    except Exception as e:
        return error(message=str(e))
    return success(data=ohlcv)


@app.post("/exchange/fetch/ticker")
async def cmd_fetch_ticker(item: FetchRequests):
    exchange = await create_exchange(
        exchange_name=item.exchange_name, user_settings={"enableRateLimit": True}
    )
    if exchange is None:
        return error(f'Exchange "{item.exchange_name}" is not supported yet!')
    try:
        ticker = await exchange.fetch_ticker(symbol=item.symbol)
    except Exception as e:
        return error(message=str(e))
    return success(data=ticker)


@app.post("/exchange/fetch/tickers")
async def cmd_fetch_tickers(item: FetchTickersRequests):
    exchange = await create_exchange(
        exchange_name=item.exchange_name, user_settings={"enableRateLimit": True}
    )
    if exchange is None:
        return error(f'Exchange "{item.exchange_name}" is not supported yet!')
    try:
        tickers = await exchange.fetch_tickers(symbols=item.symbols)
    except Exception as e:
        return error(message=str(e))
    return success(data=tickers)


@app.post("/exchange/fetch/order_book")
async def cmd_fetch_order_book(item: FetchOrderBookRequests):
    exchange = await create_exchange(
        exchange_name=item.exchange_name, user_settings={"enableRateLimit": True}
    )
    if exchange is None:
        return error(f'Exchange "{item.exchange_name}" is not supported yet!')
    try:
        order_book = await exchange.fetch_order_book(
            symbol=item.symbol, limit=item.limit
        )
    except Exception as e:
        return error(message=str(e))
    return success(data=order_book)


@app.post("/exchange/fetch/markets")
async def cmd_fetch_markets(item: FetchMarketsRequests):
    exchange = await create_exchange(
        exchange_name=item.exchange_name, user_settings={"enableRateLimit": True}
    )
    if exchange is None:
        return error(f'Exchange "{item.exchange_name}" is not supported yet!')
    try:
        markets = await exchange.fetch_markets()
    except Exception as e:
        return error(message=str(e))
    return success(data=markets)


@app.post("/key/test")
async def cmd_test_key(item: TestKeyRequest):
    message = encode_key(encrypted=item.message, private_key_pem=PRIVATE_KEY)
    return success(data=message)
