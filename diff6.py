from PIL import Image, ImageStat
import glob
files = sorted(glob.glob("frames2/g*.jpg"))
print("idx | list_mean | card_mean | card_max")
for i,f in enumerate(files[:44]):
    im=Image.open(f).convert("L")
    listm=ImageStat.Stat(im.crop((25,30,140,220))).mean[0]
    card=im.crop((165,85,300,175))
    cm=ImageStat.Stat(card).mean[0]
    print("%3d | %8.1f | %8.1f | %3d" % (i, listm, cm, card.getextrema()[1]))
